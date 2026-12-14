/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import type { ClientActionEnvironment, RpcClient } from "@erpforall/client";
import { proof } from "../src/native-proof.js";
import { Studio } from "../src/studio.js";

afterEach(() => {
  document.body.replaceChildren();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

test.each(["inline", "inspector"])("opens the installed layout in place and edits it via %s", async (from) => {
  const source = { name: "Delivery slip", model: "stock.picking", report: "stock.report_deliveryslip" };
  const parts = ["Source Document", "Scheduled Date", "o.name"].map((label, i) => ({
    id: String(i),
    label,
    text: i < 2,
    width: i < 2,
    style: i === 2,
    kind: i < 2 ? "Label" : "Field",
    group: i < 2 ? "info" : null,
    source: "stock.picking_header",
  }));
  parts.push({ ...parts[0]!, id: "3", label: "Invoice Date", group: null, width: false });
  let saved: Record<string, unknown> | undefined;
  const call = vi.fn(async (model: string, method: string, params: Record<string, unknown>) => {
    expect(model).toBe("report.design");
    expect(params["context"]).toEqual({ allowed_company_ids: [8] });
    switch (method) {
      case "erp_installed_reports":
        return [source];
      case "erp_template_parts":
        return {
          ...source,
          parts,
          blueprint: [
            {
              kind: "info",
              children: [
                {
                  kind: "item",
                  children: [
                    { kind: "part", id: "0" },
                    { kind: "part", id: "2" },
                  ],
                },
                { kind: "item", children: [{ kind: "part", id: "3" }] },
                { kind: "item", children: [{ kind: "part", id: "1" }] },
              ],
            },
          ],
          series: "51",
          digest: "source-version",
        };
      case "search_read":
        return saved ? [{ ...saved, id: 3 }] : [];
      case "read":
        return [saved];
      case "create":
        saved = (params["vals_list"] as Record<string, unknown>[])[0];
        return [3];
      default:
        throw new Error(method);
    }
  });
  const rpc = { call } as unknown as RpcClient;
  let work: Promise<void> | undefined;
  const host = document.createElement("main");
  document.body.append(host);
  const env = {
    host,
    currentCompanyId: 8,
    companies: [{ id: 8, name: "Contoh" }],
    rpc,
    run: (f: () => Promise<void>) => {
      work = f();
    },
  } as unknown as ClientActionEnvironment;
  const click = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!.click();
  const studio = await new Studio(env).mount();
  click(".rd-report");
  await work;
  expect(document.querySelector("dialog")).toBeNull();
  expect(studio.edits.dirty()).toBe(false);
  const label = () => host.querySelector<HTMLElement>('.rd-paper [data-part="0"]')!;
  expect(label().textContent).toBe("Source Document");
  if (from === "inline") {
    label().dispatchEvent(new MouseEvent("dblclick"));
    const inline = host.querySelector<HTMLInputElement>(".rd-inline")!;
    inline.value = "Order reference";
    inline.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
  } else {
    const text = host.querySelector<HTMLInputElement>('[aria-label="Printed text"]')!;
    text.value = "Order reference";
    text.dispatchEvent(new Event("input"));
  }
  expect(label().textContent).toBe("Order reference");
  expect(studio.edits.dirty()).toBe(true);
  click('[aria-label="Undo"]');
  expect(label().textContent).toBe("Source Document");
  click('[aria-label="Redo"]');
  expect(label().textContent).toBe("Order reference");
  const width = host.querySelector<HTMLSelectElement>('[aria-label="Column width"]')!;
  width.value = "6";
  width.dispatchEvent(new Event("change"));
  expect(label().parentElement?.style.gridColumn).toBe("span 6");
  if (from === "inline") {
    const items = host.querySelectorAll(".rd-paper-item");
    items[0]!.dispatchEvent(new Event("dragstart"));
    items[2]!.dispatchEvent(new Event("drop"));
  } else click('.rd-native-order button[aria-label$=" down"]');
  expect(host.querySelector(".rd-paper-item")?.textContent).toBe("Scheduled Date");
  expect(host.querySelectorAll(".rd-paper-item")[1]?.textContent).toBe("Invoice Date");
  expect(label().parentElement?.textContent).toContain("o.name");
  click('.rd-paper [data-part="2"]');
  expect(document.querySelector('.rd-native input[aria-label="Printed text"]')).toBeNull();
  const size = document.querySelector<HTMLInputElement>('.rd-native input[type="range"]')!;
  size.value = "14";
  size.dispatchEvent(new Event("input"));
  click('.rd-native [aria-label="Save draft"]');
  await work;
  expect(studio.edits.dirty()).toBe(false);
  click('[aria-label="Reports"]');
  expect(host.querySelector(".rd-report")).not.toBeNull();
  click(".rd-report");
  await work;
  expect(label().textContent).toBe("Order reference");
  expect(label().parentElement?.style.gridColumn).toBe("span 6");
  expect(host.querySelector(".rd-paper-item")?.textContent).toBe("Scheduled Date");
  label().dispatchEvent(new MouseEvent("dblclick"));
  const pending = host.querySelector<HTMLInputElement>(".rd-inline")!;
  pending.value = "Discard this";
  expect(studio.edits.dirty()).toBe(true);
  pending.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  expect(studio.edits.dirty()).toBe(false);
  expect(label().textContent).toBe("Order reference");
  studio.dispose();
  expect(saved).toMatchObject({
    series: "51",
    revision: 1,
    company_id: 8,
    state: "draft",
    target: "ir.actions.report",
  });
  expect(JSON.parse(String(saved!["layout"]))).toEqual({
    schema: 1,
    digest: "source-version",
    changes: { "0": { text: "Order reference", span: 6 }, "2": { size: 14 } },
    order: { info: ["1", "0"] },
  });
});

test("PDF preview coalesces edits, ignores superseded records and stops on exit", async () => {
  vi.useFakeTimers();
  let fail!: (e: Error) => void;
  const render = vi.fn(
    (id: number) =>
      new Promise((_, reject) => {
        expect(id).toBeGreaterThan(0);
        fail = reject;
      }),
  );
  const preview = proof(render);
  preview.refresh();
  await vi.runAllTimersAsync();
  expect(render).not.toHaveBeenCalled();
  preview.show(1);
  await vi.advanceTimersByTimeAsync(1);
  preview.show(2);
  preview.refresh();
  preview.refresh();
  await vi.advanceTimersByTimeAsync(600);
  expect(render).toHaveBeenCalledTimes(1);
  fail(new Error("stale"));
  await vi.advanceTimersByTimeAsync(1);
  expect(render).toHaveBeenLastCalledWith(2);
  expect(preview.node.textContent).not.toContain("stale");
  fail(new Error("Choose another document"));
  await vi.advanceTimersByTimeAsync(1);
  expect(preview.node.textContent).toContain("Choose another document");
  preview.refresh();
  preview.hide();
  await vi.runAllTimersAsync();
  expect(render).toHaveBeenCalledTimes(2);
  expect(preview.node.hidden).toBe(true);
});
