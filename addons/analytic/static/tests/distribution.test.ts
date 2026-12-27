/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, it, vi } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import {
  allocations,
  distribution,
  type Dimension,
} from "../src/distribution.js";
import { allocationWidget } from "../src/client.js";
import { type WidgetEnvironment } from "@erpforall/client";
const plans: Dimension[] = [
  { id: 8, name: "Region", default_applicability: "optional" },
  { id: 3, name: "Cost center", default_applicability: "mandatory" },
];
const values = new Map([
  [11, { id: 11, plan_id: 3, name: "East" }],
  [12, { id: 12, plan_id: 3, name: "West" }],
  [22, { id: 22, plan_id: 8, name: "Java" }],
]);
it("keeps unused search and pagination controls hidden despite the shell button display rule", () => {
  const style = document.createElement("style");
  style.textContent =
    ".erp-button { display: inline-flex; } " +
    readFileSync(
      resolve(process.cwd(), "../addons/analytic/static/src/distribution.css"),
      "utf8",
    );
  document.head.append(style);
  const axes = document.createElement("div");
  axes.className = "analytic-allocation-axes";
  const more = document.createElement("button"),
    search = document.createElement("input");
  more.className = "erp-button";
  more.hidden = true;
  search.hidden = true;
  axes.append(more, search);
  document.body.append(axes);
  try {
    expect(getComputedStyle(more).display).toBe("none");
    expect(getComputedStyle(search).display).toBe("none");
    more.hidden = false;
    expect(getComputedStyle(more).display).toBe("inline-flex");
  } finally {
    axes.remove();
    style.remove();
  }
});
it("preserves exact shares and writes one canonical combination per portion", () => {
  expect(
    distribution(
      allocations({ "22,11": "33.333333", "12,22": 66.666667 }),
      plans,
      values,
    ),
  ).toEqual({ "11,22": 33.333333, "12,22": 66.666667 });
  expect(distribution(allocations({ "11": 100 }), plans, values)).toEqual({
    "11": 100,
  });
  expect(distribution([], plans, values)).toEqual({});
});
it("rejects missing required dimensions, repeated plans, repeated combinations and incomplete totals", () => {
  for (const rows of [
    [{ accounts: [22], percent: "100" }],
    [{ accounts: [11, 12], percent: "100" }],
    [
      { accounts: [11], percent: "66.66" },
      { accounts: [11], percent: "33.34" },
    ],
    [{ accounts: [11, 22], percent: "99.999999" }],
  ]) {
    expect(() => distribution(rows, plans, values)).toThrow();
  }
});
it("scopes an unsaved line to its parent company's dimensions and retains the old value on cancel", async () => {
  Object.defineProperties(HTMLDialogElement.prototype, {
    showModal: {
      configurable: true,
      value() {
        this.open = true;
      },
    },
    close: {
      configurable: true,
      value() {
        this.open = false;
      },
    },
  });
  const call = vi.fn(async (model: string) =>
    model === "account.analytic.plan" ? plans : [],
  );
  const change = vi.fn();
  const jobs: Promise<void>[] = [];
  const env = {
    field: { name: "analytic_distribution", kind: "text", readonly: false },
    value: {},
    parentValues: { company_id: { id: 2 } },
    context: { allowed_company_ids: [1, 2] },
    rpc: { call },
    change,
    run: (job: () => Promise<void>) => {
      jobs.push(job());
    },
    report: (e: unknown) => {
      throw e;
    },
  } as unknown as WidgetEnvironment;
  const control = allocationWidget(env);
  document.body.append(control.node);
  control.node.click();
  await Promise.all(jobs);
  expect(call.mock.calls[0]).toEqual([
    "account.analytic.plan",
    "search_read",
    expect.objectContaining({
      domain: ["|", ["company_id", "=", false], ["company_id", "=", 2]],
    }),
    expect.anything(),
  ]);
  const cancel = Array.from(document.querySelectorAll("dialog button")).find(
    (b) => b.textContent === "Cancel",
  ) as HTMLButtonElement;
  cancel.click();
  expect(change).not.toHaveBeenCalled();
  expect(document.querySelector("dialog")).toBeNull();
  control.dispose();
  control.node.remove();
});

it("opens on the allocation the form holds by then", async () => {
  const jobs: (() => Promise<void>)[] = [];
  const env = {
    field: { name: "analytic_distribution", kind: "text", readonly: false },
    value: { "11": 100 } as Record<string, number>,
    context: {},
    rpc: {
      call: async (model: string) =>
        model === "account.analytic.plan" ? plans : [...values.values()],
    },
    change: vi.fn(),
    run: (job: () => Promise<void>) => jobs.push(job),
    report: (e: unknown) => {
      throw e;
    },
  };
  const control = allocationWidget(env as unknown as WidgetEnvironment);
  document.body.append(control.node);
  control.node.click();
  // The server answers an earlier edit before the dialog opens.
  env.value = { "11": 60, "12": 40 };
  await jobs[0]!();
  expect(
    [
      ...document.querySelectorAll<HTMLInputElement>(
        'dialog input[type="number"]',
      ),
    ].map((input) => input.value),
  ).toEqual(["60", "40"]);
  expect(control.node.textContent).toBe("2 allocations");
  control.dispose();
  control.node.remove();
});

it("reads a saved archived value in a posted distribution", async () => {
  Object.defineProperties(HTMLDialogElement.prototype, {
    showModal: {
      configurable: true,
      value() {
        this.open = true;
      },
    },
    close: {
      configurable: true,
      value() {
        this.open = false;
      },
    },
  });
  const call = vi.fn(async (model: string) =>
    model === "account.analytic.plan" ? plans : [values.get(11)!],
  );
  const jobs: Promise<void>[] = [];
  const env = {
    field: { name: "analytic_distribution", kind: "text", readonly: true },
    mode: "read",
    value: { "11": 100 },
    context: {},
    rpc: { call },
    run: (job: () => Promise<void>) => jobs.push(job()),
    report: (e: unknown) => {
      throw e;
    },
  } as unknown as WidgetEnvironment;
  const control = allocationWidget(env);
  document.body.append(control.node);
  control.node.click();
  await Promise.all(jobs);
  expect(call).toHaveBeenCalledWith(
    "account.analytic.account",
    "search_read",
    expect.objectContaining({
      domain: [["id", "in", [11]]],
      context: { active_test: false },
    }),
    expect.anything(),
  );
  expect(document.querySelector("dialog")?.textContent).toContain("East");
  control.dispose();
  control.node.remove();
});
