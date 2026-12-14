/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import type { ClientActionEnvironment, RpcClient } from "@erpforall/client";
import { block, fit, page, parseLayout, sample, starter, validate } from "../src/layout.js";
import { shift } from "../src/canvas.js";
import { decorateReceipt, draw, paginate } from "../src/render.js";
import { latest, LayoutStore, receipt, type Revision } from "../src/store.js";
import { Studio } from "../src/studio.js";

afterEach(() => {
  document.body.replaceChildren();
});
const rev: Revision = {
  id: 2,
  name: "Quotation",
  target: "sale.order",
  series: "a",
  revision: 2,
  state: "published",
  create_date: "2026-01-01",
};
const draft: Revision = { ...rev, id: 3, revision: 3, state: "draft" };
test("draft changes cannot replace a publication and withdrawal keeps the revision history", () => {
  const records = [draft, rev, { ...rev, revision: 1, id: 1 }];
  expect(latest(records)).toEqual([draft]);
  expect(latest(records, true)).toEqual([rev]);
  expect(latest([...records, { ...rev, state: "retired", id: 4, revision: 4 }], true)).toEqual([]);
});
test.each(["sale.order", "purchase.order", "account.move", "res.partner"])(
  "round trip %s, reject hostile images, style and coordinates",
  (target) => {
    const { layout } = starter(target);
    expect(parseLayout(JSON.stringify(layout))).toEqual(layout);
    for (const bad of [
      block("image", 1, 1, 4, 4, { text: "https://example.invalid/logo" }),
      block("box", -1, 1, 2, 2),
      block("field", 1, 1, 5, 4, { field: "a.b()" }),
      block("text", 1, 1, 5, 4, { color: "url(x)" }),
      layout.blocks[0]!,
    ]) {
      expect(() => validate({ ...layout, blocks: [...layout.blocks, bad] })).toThrow();
    }
  },
);
test("the group stops at the page edge while preserving offsets and individual sizes", () => {
  const doc = starter();
  const [a, b] = shift([block("text", 2, 4, 10, 10), block("text", 14, 4, 8, 9)], doc.layout, -18, 500);
  expect(a).toMatchObject({ x: 0, y: 287 });
  expect(b).toMatchObject({ x: 12, y: 287 });
  expect(fit({ ...a!, h: 400, w: 800 }, doc.layout)).toMatchObject(page(doc.layout));
});
test("multipage document repeats headers and prints all rows and the grand total once", () => {
  const doc = starter(),
    row = sample(doc);
  row["order_line"] = Array.from({ length: 80 }, (_, n) => ({ name: "row " + n, price_subtotal: 10 }));
  const pages = paginate(doc.layout, row);
  expect(pages.length).toBeGreaterThan(1);
  const text = pages.flatMap((page) =>
    Array.from(page.querySelectorAll("tbody tr td:first-child"), (n) => n.textContent),
  );
  expect(text).toEqual(Array.from({ length: 80 }, (_, i) => "row " + i));
  expect(pages.every((p) => p.querySelectorAll("thead tr").length === 1)).toBe(true);
  expect(pages.filter((p) => p.textContent.includes("Total"))).toHaveLength(1);
  expect(pages.at(-1)?.querySelector(".rd-page")?.textContent).toBe(pages.length + " / " + pages.length);
  const node = draw(block("field", 1, 1, 20, 10, { field: "name" }), { name: "<img onerror=alert(1)>" });
  expect(node.querySelector("img")).toBeNull();
  expect(node.textContent).toContain("onerror");
});
test.each(["58", "80"] as const)(
  "receipt %s preserves mandatory content and keeps all user blocks outside it",
  (width) => {
    const doc = starter("pos.receipt", width);
    validate(doc.layout);
    const paper = document.createElement("article"),
      original = document.createElement("strong");
    original.textContent = "DUPLICATE 100.00";
    paper.append(original);
    decorateReceipt(doc.layout, paper, sample(doc));
    expect(paper.children[1]).toBe(original);
    expect(paper.lastElementChild?.querySelector("svg path")).toBeTruthy();
    expect(() => validate({ ...doc.layout, blocks: [...doc.layout.blocks, block("text", 3, 40, 30, 8)] })).toThrow();
    expect(() => validate({ ...doc.layout, blocks: doc.layout.blocks.filter((b) => b.type !== "receipt") })).toThrow();
  },
);
test("receipt loading respects active company and roll width", async () => {
  const doc = starter("pos.receipt", "58");
  const version = { ...rev, target: doc.target, series: doc.series };
  const call = vi.fn(async (_model: string, method: string, args: Record<string, unknown>) => {
    expect(args["context"]).toEqual({ allowed_company_ids: [9] });
    return method === "read"
      ? [{ ...version, layout: JSON.stringify(doc.layout), company_id: [9, "Contoh"] }]
      : [version];
  });
  const decorate = await receipt({ call } as unknown as RpcClient, 9);
  const p = document.createElement("article");
  decorate!(p, 80, {});
  expect(p.childElementCount).toBe(0);
  decorate!(p, 58, { storeName: "Store", receiptNumber: "1234" });
  expect(p.textContent).toContain("Store");
});
test("readable detail records are loaded in batches and restored in source order, partial responses fail", async () => {
  const doc = starter();
  doc.layout.blocks = doc.layout.blocks.filter((b) => b.type === "table");
  const table = doc.layout.blocks[0]!;
  table.columns = table.columns.slice(0, 1);
  let filtered = false;
  const call = vi.fn(async (model: string, method: string, args: Record<string, unknown>) => {
    expect(args["context"]).toEqual({ allowed_company_ids: [8] });
    if (method === "fields_get")
      return model === "sale.order"
        ? { order_line: { type: "one2many", relation: "sale.order.line" } }
        : { name: { type: "char" } };
    expect(method).toBe("read");
    if (model === "sale.order") return [{ id: 1, order_line: [22, 21] }];
    if (filtered) return [{ id: 21, name: "A" }];
    return [
      { id: 21, name: "A" },
      { id: 22, name: "B" },
    ];
  });
  const store = new LayoutStore({ call } as unknown as RpcClient, 8);
  expect((await store.records(doc, [1]))[0]?.["order_line"]).toEqual([
    { id: 22, name: "B" },
    { id: 21, name: "A" },
  ]);
  expect(call.mock.calls.filter(([model, method]) => model === "sale.order.line" && method === "read")).toHaveLength(1);
  filtered = true;
  await expect(store.records(doc, [1])).rejects.toThrow("unavailable");
});
test("a concurrent conflict leaves the original revision and draft intact", async () => {
  const doc = starter();
  doc.revision = 5;
  const call = vi.fn().mockRejectedValueOnce(new Error("conflict")).mockResolvedValueOnce([42]);
  const store = new LayoutStore({ call } as unknown as RpcClient, 1);
  await expect(store.save(doc, "draft")).rejects.toThrow("conflict");
  expect(doc.revision).toBe(5);
  await store.save(doc, "draft");
  expect(doc.revision).toBe(6);
  expect(call.mock.calls[1]![2].vals_list[0].layout).not.toContain("PT Contoh");
});
async function browse(restored?: unknown) {
  const host = document.createElement("main");
  document.body.append(host);
  const roll = { ...rev, id: 4, name: "Counter receipt", target: "pos.receipt", series: "58" };
  const call = vi.fn(async (_model: string, method: string, params: Record<string, unknown>) => {
    switch (method) {
      case "erp_installed_reports":
        return [{ name: "Delivery slip", report: "stock.slip", model: "stock.picking" }];
      case "search_read":
        return [roll, draft, rev];
      case "read": {
        const receipt = (params["ids"] as number[])[0] === roll.id;
        const doc = receipt ? starter("pos.receipt", "58") : starter();
        return [{ ...(receipt ? roll : draft), company_id: 1, layout: JSON.stringify(doc.layout) }];
      }
      case "fields_get":
        return {};
      default:
        throw new Error(method);
    }
  });
  let work: Promise<void> | undefined;
  const editor = await new Studio({
    host,
    currentCompanyId: 1,
    companies: [{ id: 1, name: "Contoh" }],
    restored,
    notice: vi.fn(),
    rpc: { call },
    run: (fn: () => Promise<void>) => {
      work = fn();
    },
  } as unknown as ClientActionEnvironment).mount();
  return {
    editor,
    host,
    call,
    open: async () => {
      host.querySelector<HTMLButtonElement>(".rd-report")!.click();
      await work;
    },
  };
}

test("Reports opens on metadata only, filters the latest layouts and keeps the search on return", async () => {
  const { editor, host, call, open } = await browse();
  expect(call.mock.calls.map((c) => c[1])).toEqual(["search_read", "erp_installed_reports"]);
  for (const [, , params] of call.mock.calls) expect(params["context"]).toEqual({ allowed_company_ids: [1] });
  expect(host.querySelector(".rd-sheet")).toBeNull();
  expect(editor.edits.dirty()).toBe(false);
  expect(host.querySelectorAll(".rd-report")).toHaveLength(3);
  expect(host.querySelector(".rd-catalogue")!.textContent).toContain("Draft · v3");
  const filter = (name: string) => host.querySelector<HTMLButtonElement>(`[aria-label="${name}"]`)!.click();
  filter("POS receipts");
  expect(host.querySelectorAll(".rd-report")).toHaveLength(1);
  expect(host.querySelector(".rd-report")!.textContent).toContain("58 mm");
  await open();
  expect(editor.captureState()).toMatchObject({ revisionId: 4 });
  filter("Reports");
  expect(host.querySelector('[aria-label="POS receipts"]')!.getAttribute("aria-pressed")).toBe("true");
  filter("All");
  const search = host.querySelector<HTMLInputElement>('input[type="search"]')!;
  search.value = "stock.slip";
  search.dispatchEvent(new Event("input"));
  expect(host.querySelector(".rd-report")!.textContent).toContain("Delivery slip");
  filter("Custom layouts");
  expect(host.querySelector(".rd-report")).toBeNull();
  filter("Clear filters");
  expect(host.querySelectorAll(".rd-report")).toHaveLength(3);
  editor.dispose();
});

test("browser navigation restores only an explicitly selected current revision and its filters", async () => {
  const filter = { kind: "Custom layouts", query: "quotation" };
  const { editor, host } = await browse({ revisionId: draft.id, filter });
  expect(host.querySelector(".rd-sheet")).not.toBeNull();
  host.querySelector<HTMLButtonElement>('[aria-label="Reports"]')!.click();
  expect(host.querySelector<HTMLInputElement>('input[type="search"]')!.value).toBe(filter.query);
  expect(host.querySelectorAll(".rd-report")).toHaveLength(1);
  editor.dispose();
  const stale = await browse({ revisionId: rev.id, filter });
  expect(stale.host.querySelector(".rd-sheet")).toBeNull();
  expect(stale.host.querySelector(".rd-report")!.textContent).toContain("Draft · v3");
  stale.editor.dispose();
});
test("the editor marks edits dirty, undoes and redoes an insertion, and cleans up", async () => {
  const { editor, host, open } = await browse();
  host.querySelector<HTMLButtonElement>('[aria-label="Custom layouts"]')!.click();
  await open();
  expect(editor.captureState()).toMatchObject({ revisionId: draft.id });
  const count = () => host.querySelectorAll(".rd-sheet .rd-block").length;
  const initial = count();
  const click = (name: string) => host.querySelector<HTMLButtonElement>('button[aria-label="' + name + '"]')!.click();
  click("Text");
  expect(editor.edits.dirty()).toBe(true);
  expect(count()).toBe(initial + 1);
  click("Undo");
  expect(count()).toBe(initial);
  expect(editor.edits.dirty()).toBe(false);
  click("Redo");
  expect(count()).toBe(initial + 1);
  editor.edits.discard();
  expect(count()).toBe(initial);
  click("Reports");
  expect(host.querySelector(".rd-sheet")).toBeNull();
  expect(host.querySelectorAll(".rd-report")).toHaveLength(1);
  expect(editor.edits.dirty()).toBe(false);
  editor.dispose();
  expect(host.childElementCount).toBe(0);
});
test("withdrawal records only the public revision, never the intervening private draft", async () => {
  const doc = starter();
  doc.revision = draft.revision;
  doc.series = draft.series;
  doc.name = "Private name";
  const layout = structuredClone(doc.layout);
  doc.layout.blocks[1]!.text = "Confidential draft";
  const call = vi
    .fn()
    .mockResolvedValueOnce([rev])
    .mockResolvedValueOnce([{ ...rev, company_id: 1, layout: JSON.stringify(layout) }])
    .mockResolvedValueOnce([4]);
  const result = await new LayoutStore({ call } as unknown as RpcClient, 1).withdraw(doc);
  expect(result.revision).toBe(4);
  expect(call.mock.calls[2]![2].vals_list[0]).toMatchObject({
    name: rev.name,
    state: "retired",
    layout: JSON.stringify(layout),
  });
  expect(doc.revision).toBe(3);
});
test("the catalogue stays empty when only the browser ships this addon", async () => {
  const call = vi.fn().mockResolvedValue([]);
  expect(await receipt({ call } as unknown as RpcClient, 1)).toBeUndefined();
  expect(call).toHaveBeenCalledWith(
    "report.job",
    "erp_print_layouts",
    { res_model: "pos.receipt", context: { allowed_company_ids: [1] } },
    { background: true },
  );
  expect(call).toHaveBeenCalledTimes(1);
});
test("the canvas draws a single page even when a bound table contains more records", () => {
  const doc = starter(),
    row = sample(doc);
  row["order_line"] = Array.from({ length: 100 }, () => ({ name: "row" }));
  const table = doc.layout.blocks.find((b) => b.type === "table")!;
  expect(draw(table, row).querySelectorAll("tbody tr").length).toBe(
    paginate(doc.layout, row)[0]!.querySelectorAll("tbody tr").length,
  );
});
