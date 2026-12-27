/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { it, expect, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { clientActions } from "../../../web/static/src/client/registry.js";
import { drillDomain, numberText } from "../src/client.js";

const selection = {
  company: 2, row: 9, column: 0, from: "2026-01-01", to: "2026-01-31",
  filters: [[4, 580]],
};

function analysis(restored: unknown, plan = 4) {
  const host = document.createElement("div");
  const call = vi.fn(async (model: string, method: string, args: Record<string, unknown>) => {
    if (model === "account.analytic.plan") return [{ id: 4, name: "Team" }, { id: 9, name: "Region" }];
    if (model === "account.analytic.account") {
      expect(args["domain"]).toEqual([["id", "in", [580]], "|", ["company_id", "=", false], ["company_id", "=", 2]]);
      return [{ id: 580, name: "Current team name", plan_id: [plan, "Team"] }];
    }
    if (method === "analyse_dimensions") {
      return { company_id: 2, currency: "IDR", currency_digits: 0, labels: {}, cells: [], total: "0", domain: [] };
    }
    throw new Error("unexpected dimension call");
  });
  const env = {
    host, restored, currentCompanyId: 2, activeCompanyIds: [2],
    companies: [{ id: 2, name: "Contoh" }], editorLocale: { lang: "en_US", tz: "UTC" },
    openAction: vi.fn(), rpc: { call },
  } as unknown as ClientActionEnvironment;
  return { host, call, create: () => clientActions.get("account_reporting.dimension_analysis").create(env) };
}

it("restores only saved dimension choices and reads current account labels under the active company", async () => {
  const { host, call, create } = analysis(selection);
  const action = await create();
  expect(call.mock.calls.at(-1)?.[2]).toEqual({
    row_plan: 9, column_plan: 0, date_from: "2026-01-01", date_to: "2026-01-31",
    filter_accounts: [580], context: { allowed_company_ids: [2], lang: "en_US", tz: "UTC" },
  });
  expect(host.querySelector(".dimension-analysis-filter select")?.textContent).toBe("Current team name");
  expect(action.captureState?.()).toEqual(selection);
  host.querySelector("form")!.dispatchEvent(new Event("change"));
  expect(action.captureState?.()).toBeUndefined();
  action.dispose();
  expect(host.childElementCount).toBe(0);
});

it("refuses a different company, missing axis or reassigned account without running a wider analysis", async () => {
  for (const { create, call } of [
    analysis({ ...selection, company: 1 }), analysis({ ...selection, row: 12 }), analysis(selection, 9),
  ]) {
    await expect(create()).rejects.toThrow("saved dimensions");
    expect(call.mock.calls.some(([, method]) => method === "analyse_dimensions")).toBe(false);
  }
});
it("keeps the report period, company and filters while drilling an unassigned axis", () => {
  const summary = {
    company_id: 2,
    currency: "IDR",
    currency_digits: 0,
    labels: {},
    cells: [],
    total: "100",
    domain: [
      ["company_id", "=", 2],
      ["date", ">=", "2026-11-01"],
      ["dimension_ids", "any", [["account_id", "=", 33]]],
    ],
  };
  expect(
    drillDomain(summary, 1, 2, { row: 11, column: 0, items: 2, amount: "100" }),
  ).toEqual([
    ...summary.domain,
    [
      "dimension_ids",
      "any",
      [
        ["plan_id", "=", 1],
        ["account_id", "=", 11],
      ],
    ],
    ["dimension_ids", "not any", [["plan_id", "=", 2]]],
  ]);
  expect(
    drillDomain(summary, 1, 0, { row: 11, column: 0, items: 2, amount: "100" }),
  ).toHaveLength(summary.domain.length + 1);
});

it("retains the accounting currency precision without rounding large integers to binary floats", () => {
  expect(numberText("-40", "en_US", 2)).toBe("-40.00");
  expect(numberText("12345678901234567891.120000", "en_US", 2)).toBe("12,345,678,901,234,567,891.12");
  expect(numberText("400", "id_ID", 0)).toBe("400");
});
