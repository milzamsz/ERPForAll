/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, it, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { budgetImpact } from "../src/budget-impact.js";
import { auditComponent } from "../../../../web/testing/axe.js";

it("shows a corrective credit in company currency and distinguishes no budget", async () => {
  const host = document.createElement("div");
  const call = vi.fn().mockResolvedValueOnce({
    accounting_date: "2026-05-01",
    rows: [{
      label: "Maintenance", from: "2026-01-01", to: "2026-12-31", currency: "IDR",
      released: "100000000", actual: "110000000", reserved: "0", committed: "0",
      commitment_change: "0", projected_committed: "0", actual_change: "-15000000",
      projected_actual: "95000000", current_utilization: "110000000", change: "-15000000",
      utilization: "95000000", current_available: "-10000000", availability_change: "15000000",
      available: "5000000", decision: "pass", check_commitments: true,
    }],
  }).mockResolvedValueOnce({ accounting_date: "2026-05-01", rows: [] });
  const env = {
    host, rpc: { call }, action: { params: { move_id: 9 } }, editorLocale: { lang: "id_ID" },
  } as unknown as ClientActionEnvironment;
  const handle = await budgetImpact(env);
  expect(call).toHaveBeenCalledWith("account.move", "preview_budget_impact", { ids: [9] });
  expect(host.textContent).toContain("IDR · AVC · Pass");
  expect(host.textContent).toContain("-15.000.000");
  expect(host.textContent).toContain("95.000.000");
  expect(host.querySelector("tbody tr:last-child td:last-child")?.textContent).toBe("5.000.000");
  document.body.append(host);
  await auditComponent(host);
  handle.dispose();
  const empty = await budgetImpact(env);
  expect(host.textContent).toContain("No applicable budget");
  empty.dispose();
  host.remove();
});
