/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, it } from "vitest";
import {
  allocationDraft,
  allocationTotals,
  draftDocument,
  percentageAmounts,
  percentageShares,
} from "../src/bill-dimensions.js";

it("opens the PO distribution as explicit combinations, preserving a fixed amount on a price change", () => {
  expect(allocationDraft(null, { "11,22": 60, "12,23": 40 }, 99)).toEqual({
    mode: "percent",
    rows: [
      { accounts: [11, 22], value: "60" },
      { accounts: [12, 23], value: "40" },
    ],
  });
  const draft = {
    mode: "amount" as const,
    rows: [
      { accounts: [11, 22], value: "600000" },
      { accounts: [12, 23], value: "400000" },
    ],
  };
  expect(allocationTotals(draft, "1000000")).toEqual({
    allocated: "1000000",
    remaining: "0",
  });
  expect(allocationTotals(draft, "1000001")).toEqual({
    allocated: "1000000",
    remaining: "1",
  });
  expect(draftDocument(draft)).toEqual(draft);
});
it("keeps money exact, reports over-allocation, and accepts an incomplete valid draft", () => {
  expect(
    allocationTotals(
      {
        mode: "amount",
        rows: [
          { accounts: [4], value: "0.10" },
          { accounts: [7], value: "0.21" },
        ],
      },
      "0.30",
    ),
  ).toEqual({ allocated: "0.31", remaining: "-0.01" });
  expect(
    allocationTotals(
      { mode: "percent", rows: [{ accounts: [7], value: "33.333333" }] },
      "100",
    ),
  ).toEqual({ allocated: "33.333333", remaining: "66.666667" });
  expect(
    draftDocument({ mode: "percent", rows: [{ accounts: [7], value: "60" }] })
      .rows[0]?.value,
  ).toBe("60");
  expect(() =>
    draftDocument({
      mode: "amount",
      rows: [
        { accounts: [8, 5], value: "20" },
        { accounts: [5, 8], value: "1" },
      ],
    }),
  ).toThrow(/twice/);
});

import { beforeAll, vi } from "vitest";
import {
  type ClientActionEnvironment,
  type WidgetEnvironment,
} from "@erpforall/client";
import { FormUse } from "../../../web/static/src/client/form-changes.js";
import { billDimensions } from "../src/bill-client.js";
import { journalPreview } from "../src/journal-preview.js";
import { auditComponent } from "../../../../web/testing/axe.js";

it("shows the amount left on the document currency grid in percentage mode", () => {
  expect(percentageAmounts("1000000", "60", "1")).toEqual({
    allocated: "600000",
    remaining: "400000",
  });
  expect(percentageAmounts("10.10", "33.33", "0.05")).toEqual({
    allocated: "3.35",
    remaining: "6.75",
  });
  expect(
    percentageShares(
      "0.05",
      [
        { accounts: [12, 23], value: "50" },
        { accounts: [11, 22], value: "50" },
      ],
      "0.05",
    ),
  ).toEqual(["0", "0.05"]);
  expect(
    percentageShares(
      "1000000",
      [
        { accounts: [11, 22], value: "60" },
        { accounts: [12, 23], value: "40" },
      ],
      "1",
    ),
  ).toEqual(["600000", "400000"]);
});

it("allows a draft with a changed account or company policy to clear its previous allocation", () => {
  const change = vi.fn();
  const handle = billDimensions({
    field: { readonly: false },
    mode: "edit",
    viewContext: "list",
    values: { bill_dimension_clear_only: true },
    value: { mode: "amount", rows: [] },
    run: vi.fn(),
    change,
  } as unknown as WidgetEnvironment);
  const clear = handle.node.querySelector<HTMLButtonElement>("button")!;
  expect(clear.textContent).toBe("Clear allocation");
  clear.click();
  expect(change).toHaveBeenCalledWith(null);
  expect(handle.node.querySelector("select")).toBeNull();
  handle.dispose();
});

beforeAll(() => {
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
});

it.each([
  ["form", "button[aria-haspopup]"],
  ["list", "button.bill-assignment-trigger"],
])("opens the split on what the %s holds by then", async (viewContext, opener) => {
  const jobs: (() => Promise<void>)[] = [];
  const env = {
    field: { name: "bill_dimension_allocation", readonly: false },
    context: {},
    mode: "edit",
    viewContext,
    editorLocale: { lang: "id_ID" },
    values: {
      company_id: 1,
      analytic_distribution: { "11": 100 },
      price_subtotal: "1000000",
      currency_id: { id: 9, display_name: "IDR" },
    } as Record<string, unknown>,
    value: null as unknown,
    rpc: {
      call: async (model: string) =>
        model === "account.analytic.plan"
          ? [{ id: 1, name: "Department", default_applicability: "optional" }]
          : model === "res.currency"
            ? [{ rounding: "1" }]
            : [11, 12].map((id) => ({
                id,
                name: "Team " + id,
                plan_id: [1, "Department"],
              })),
    },
    change: vi.fn(),
    run: (job: () => Promise<void>) => jobs.push(job),
    report: (e: unknown) => {
      throw e;
    },
  };
  const handle = billDimensions(env as unknown as WidgetEnvironment);
  document.body.append(handle.node);
  for (const job of jobs.splice(0)) await job();
  handle.node.querySelector<HTMLButtonElement>(opener)!.click();
  // The server answers an earlier edit before the dialog opens.
  Object.assign(env.values, {
    price_subtotal: "2000000",
    currency_id: { id: 10, display_name: "USD" },
  });
  env.value = {
    mode: "percent",
    rows: [
      { accounts: [11], value: "60" },
      { accounts: [12], value: "40" },
    ],
  };
  for (const job of jobs.splice(0)) await job();
  const modal = document.querySelector("dialog")!;
  expect(modal.querySelectorAll(".bill-row-amount")).toHaveLength(2);
  expect(modal.querySelector("output")!.textContent).toContain("2.000.000 USD");
  handle.dispose();
  handle.node.remove();
});

it("keeps the form from being drawn again while a line's dimensions are chosen in place", async () => {
  const jobs: Promise<void>[] = [];
  const handle = billDimensions({
    field: { name: "bill_dimension_allocation", readonly: false },
    context: {},
    mode: "edit",
    viewContext: "list",
    values: { company_id: 1, price_subtotal: "1000000" },
    value: null,
    rpc: {
      call: async (model: string) =>
        model === "account.analytic.plan"
          ? [{ id: 1, name: "Department", default_applicability: "optional" }]
          : [{ id: 11, name: "Ops", plan_id: [1, "Department"] }],
    },
    run: (job: () => Promise<void>) => jobs.push(job()),
  } as unknown as WidgetEnvironment);
  document.body.append(handle.node);
  const use = new FormUse(() => [handle.node]);
  const chip = handle.node.querySelector<HTMLButtonElement>("button")!;
  const cancel = () =>
    [...handle.node.querySelectorAll("button")].find(
      (b) => b.textContent === "Cancel",
    )!;
  expect(use.occupied()).toBe(false);
  chip.click();
  await Promise.all(jobs);
  expect(use.occupied()).toBe(true);
  cancel().click();
  expect(use.occupied()).toBe(false);
  use.dispose();
  handle.dispose();
  handle.node.remove();
});

it("applies one combination inline and retains the original on cancelling a split", async () => {
  const plans = [
    { id: 1, name: "Department", default_applicability: "mandatory" },
    { id: 2, name: "Project", default_applicability: "optional" },
  ];
  const members = [
    { id: 11, name: "Ops", plan_id: [1, "Department"] },
    { id: 22, name: "Alpha", plan_id: [2, "Project"] },
  ];
  const change = vi.fn();
  const jobs: Promise<void>[] = [];
  const call = vi.fn(
    async (model: string, _: string, args: { domain: unknown[][] }) => {
      if (model === "account.analytic.plan") return plans;
      if (model === "res.currency") return [{ rounding: "1" }];
      const term = args.domain.find((d) => d[0] === "plan_id");
      return term ? members.filter((m) => m.plan_id[0] === term[2]) : members;
    },
  );
  const env = {
    field: { name: "bill_dimension_allocation", readonly: false },
    context: {},
    parentValues: { company_id: 1 },
    editorLocale: { lang: "id_ID" },
    values: {
      analytic_distribution: { "11,22": "100" },
      price_subtotal: "1000000",
      currency_id: { id: 9, display_name: "IDR" },
    },
    value: null,
    rpc: { call },
    change,
    run: (job: () => Promise<void>) => jobs.push(job()),
    report: (e: unknown) => {
      throw e;
    },
  } as unknown as WidgetEnvironment;
  const handle = billDimensions(env);
  document.body.append(handle.node);
  const settle = async () => {
    for (let i = 0; i < jobs.length; i++) await jobs[i];
  };
  await settle();
  const project = handle.node.querySelector<HTMLSelectElement>(
    'select[aria-label^="Project"]',
  )!;
  expect(project.value).toBe("22");
  project.value = "";
  project.dispatchEvent(new Event("change"));
  expect(change).toHaveBeenLastCalledWith({
    mode: "percent",
    rows: [{ accounts: [11], value: "100" }],
  });
  const split = handle.node.querySelector<HTMLButtonElement>(
    "button[aria-haspopup]",
  )!;
  split.click();
  await settle();
  let modal = document.querySelector("dialog")!;
  const mode = modal.querySelector("select")!;
  mode.value = "amount";
  mode.dispatchEvent(new Event("change"));
  const input = modal.querySelector<HTMLInputElement>(
    'input[inputmode="decimal"]',
  )!;
  expect(input.value).toBe("");
  input.value = "600000";
  input.dispatchEvent(new Event("input"));
  expect(modal.querySelector("output")?.textContent).toContain("400.000 IDR");
  const coverage = modal.querySelector(
    'dl[aria-label="Allocation by dimension"]',
  )!;
  expect(coverage.textContent).toContain("Department600.000 IDRRequired");
  const account = modal.querySelector<HTMLSelectElement>(
    'select[aria-label^="Department"]',
  )!;
  account.value = "";
  account.dispatchEvent(new Event("change"));
  expect(coverage.textContent).toContain("Department0 IDRRequired");
  expect(coverage.textContent).toContain("Project600.000 IDR");
  [...modal.querySelectorAll("button")]
    .find((b) => b.textContent === "Cancel")!
    .click();
  expect(change).toHaveBeenCalledTimes(1);
  split.click();
  await settle();
  modal = document.querySelector("dialog")!;
  expect(modal.querySelector("select")!.value).toEqual("percent");
  expect(modal.querySelector("dl")?.textContent).toBe(
    "Department100%Project100%",
  );
  expect(modal.querySelector(".bill-row-amount")?.textContent).toContain(
    "1.000.000 IDR",
  );
  modal.dispatchEvent(new Event("cancel", { cancelable: true }));
  expect(document.activeElement).toBe(split);
  handle.dispose();
  handle.node.remove();
  expect(document.querySelector("dialog")).toBeNull();

  call.mockClear();
  const embedded = billDimensions({
    ...env,
    viewContext: "list",
    mode: "edit",
  });
  document.body.append(embedded.node);
  const second = billDimensions({
    ...env,
    viewContext: "list",
    mode: "read",
    value: { mode: "percent", rows: [{ accounts: [11, 22], value: "60" }] },
  });
  document.body.append(second.node);
  // Only selected names are batch-read on idle bill cells. The master list waits for activation.
  expect(call).not.toHaveBeenCalled();
  await settle();
  expect(call).toHaveBeenCalledTimes(1);
  expect(embedded.node.textContent).toContain("Ops / Alpha");
  expect(second.node.textContent).toContain("60%");
  expect(second.node.textContent).toContain("40% unallocated");
  expect(
    second.node.querySelector("button")?.getAttribute("aria-label"),
  ).toContain("Department · Ops / Project · Alpha");
  const trigger = embedded.node.querySelector<HTMLButtonElement>(
    "button.bill-assignment-trigger",
  )!;
  trigger.click();
  await settle();
  expect(
    embedded.node.querySelector<HTMLSelectElement>(
      'select[aria-label^="Department"]',
    )!.value,
  ).toBe("11");
  expect(document.querySelector("dialog")).toBeNull();
  const select = embedded.node.querySelector<HTMLSelectElement>(
    'select[aria-label^="Project"]',
  )!;
  expect(select.options[0]?.textContent).toBe("Unassigned (optional)");
  select.value = "";
  select.dispatchEvent(new Event("change"));
  select.dispatchEvent(
    new KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    }),
  );
  expect(trigger.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(trigger);
  expect(change).toHaveBeenCalledTimes(1);
  trigger.click();
  await settle();
  expect(
    embedded.node.querySelector<HTMLSelectElement>(
      'select[aria-label^="Project"]',
    )?.value,
  ).toBe("22");
  const projectAgain = embedded.node.querySelector<HTMLSelectElement>(
    'select[aria-label^="Project"]',
  )!;
  projectAgain.value = "";
  projectAgain.dispatchEvent(new Event("change"));
  [...embedded.node.querySelectorAll("button")]
    .find((b) => b.textContent === "Apply")!
    .click();
  expect(change).toHaveBeenLastCalledWith({
    mode: "percent",
    rows: [{ accounts: [11], value: "100" }],
  });
  second.dispose();
  second.node.remove();
  embedded.dispose();
  embedded.node.remove();
});

it("previews the complete journal from the authorized server calculation including tax and AP", async () => {
  const host = document.createElement("div"),
    rows = [
      {
        account: "Expense",
        dimensions: "Ops / Alpha",
        amount_currency: "600000",
        currency: "IDR",
        debit: "600000",
        credit: "0",
        company_currency: "IDR",
      },
      {
        account: "Expense",
        dimensions: "Sales / Beta",
        amount_currency: "400000",
        currency: "IDR",
        debit: "400000",
        credit: "0",
        company_currency: "IDR",
      },
      {
        account: "VAT",
        dimensions: "",
        amount_currency: "110000",
        currency: "IDR",
        debit: "110000",
        credit: "0",
        company_currency: "IDR",
      },
      {
        account: "Accounts payable",
        dimensions: "",
        amount_currency: "-1110000",
        currency: "IDR",
        debit: "0",
        credit: "1110000",
        company_currency: "IDR",
      },
    ];
  const call = vi.fn().mockResolvedValue({
    rows,
    reference: "BILL-17",
    accounting_date: "2026-11-30",
    company_currency: "IDR",
    total_debit: "1110000",
    total_credit: "1110000",
    difference: "0",
  });
  const handle = await journalPreview({
    host,
    rpc: { call },
    action: { params: { move_id: 9 } },
    editorLocale: { lang: "id_ID" },
  } as unknown as ClientActionEnvironment);
  expect(call).toHaveBeenCalledWith("account.move", "preview_bill_journal", {
    ids: [9],
  });
  expect(host.querySelectorAll("tbody tr")).toHaveLength(4);
  expect(host.textContent).toContain("600.000 IDR");
  expect(host.textContent).toContain("Accounts payable");
  expect(host.querySelector("tfoot")?.textContent).toContain("1.110.000 IDR");
  expect(host.textContent).toContain("Balanced");
  document.body.append(host);
  await auditComponent(host);
  handle.dispose();
  expect(host.children).toHaveLength(0);
  host.remove();
});
