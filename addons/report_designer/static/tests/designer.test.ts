/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { clientLanguage, type ClientActionEnvironment, type RpcClient } from "@erpforall/client";
import { block, fit, formatValue, page, parseLayout, sample, starter, validate } from "../src/layout.js";
import { shift } from "../src/canvas.js";
import { decorateReceipt, draw, paginate } from "../src/render.js";
import { latest, LayoutStore, receipt, reports, type Revision } from "../src/store.js";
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
test.each([
  "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/aZkAAAAASUVORK5CYII=",
  "data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2Q==",
])("preview and layout accept embedded raster logos", (text) => {
  const logo = block("image", 1, 1, 4, 4, { text });
  const { layout } = starter("sale.order");
  layout.blocks.push(logo);
  validate(layout);
  expect(draw(logo, {}).querySelector("img")?.getAttribute("src")).toBe(text);
});

test.each([
  "https://example.invalid/logo.png",
  "data:image/svg+xml;base64,PHN2Zy8+",
  "data:image/png;base64,PHN2Zy8+",
  "data:image/png;base64,/9j/4AAQ",
  "data:image/jpeg;base64,/9j/=",
  "data:image/png;base64,iVBORw0KGgo=<tag>",
])("preview rejects unsafe logos even before layout validation", (text) => {
  const logo = block("image", 1, 1, 4, 4, { text });
  expect(() => draw(logo, {})).toThrow(/PNG or JPEG/);
  const { layout } = starter("sale.order");
  layout.blocks.push(logo);
  expect(() => validate(layout)).toThrow(/PNG or JPEG/);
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
  const decorate = await receipt({ call } as unknown as RpcClient, 9, "en_US");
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
async function browse(restored?: unknown, lang = "en_US") {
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
    editorLocale: { lang, tz: "Asia/Jakarta", date_format: "%d/%m/%Y", time_format: "%H:%M:%S" },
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
  expect(await receipt({ call } as unknown as RpcClient, 1, "en_US")).toBeUndefined();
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
test("layout values follow the application language while keeping the existing format policy", () => {
  expect(formatValue("1234567.89", "amount", "id_ID")).toBe("1.234.567,89");
  expect(formatValue("1234567.89", "amount", "en_US")).toBe("1,234,567.89");
  expect(formatValue("0", "amount", "id_ID")).toBe("0,00");
  expect(formatValue("-1234567.89", "amount", "id_ID")).toBe("-1.234.567,89");
  // A decimal string keeps every digit: no lossy Number conversion before Intl.
  expect(formatValue("12345678901234567890.987654321", "amount", "id_ID")).toBe(
    "12.345.678.901.234.567.890,99",
  );
  expect(formatValue("1.23456789", "number", "id_ID")).toBe("1,234568");
  expect(formatValue(false, "amount", "id_ID")).toBe("");
  expect(formatValue(null, "date", "id_ID")).toBe("");
  expect(formatValue(undefined, "number", "id_ID")).toBe("");
  expect(formatValue("2026-12-13", "date", "id_ID")).toBe("13 Des 2026");
  expect(formatValue("2026-12-13", "date", "en_US")).toBe("Dec 13, 2026");
  // A civil date stays the same day at either end of the year, whatever the runtime zone.
  expect(formatValue("2026-01-01", "date", "id_ID")).toBe("1 Jan 2026");
  expect(formatValue("2027-01-01", "date", "en_US")).toBe("Jan 1, 2027");
  expect(formatValue("2026-12-13T23:30:00Z", "date", "id_ID")).toBe("13 Des 2026");
  // No language follows the client's selected language, never the browser's own.
  expect(formatValue("1234.5", "amount")).toBe(formatValue("1234.5", "amount", clientLanguage()));
  expect(() => formatValue("1", "amount", "!#$")).toThrowError(RangeError);
});
test.each([
  ["sr@latin", "sr-Latn"],
  ["sr@Cyrl", "sr-Cyrl"],
  ["sr_RS@latin", "sr-Latn-RS"],
])("formats amounts and dates with the script in %s", (language, tag) => {
  const amount = new Intl.NumberFormat(tag, { minimumFractionDigits: 2, maximumFractionDigits: 2 });
  const date = new Intl.DateTimeFormat(tag, { dateStyle: "medium", timeZone: "UTC" });
  expect(formatValue("1234.50", "amount", language)).toBe(amount.format(1234.5));
  expect(formatValue("2026-12-13", "date", language)).toBe(date.format(new Date("2026-12-13T00:00:00Z")));
});
test("interleaved languages never reuse the first formatter", () => {
  expect(formatValue("1234.5", "amount", "en_US")).toBe("1,234.50");
  expect(formatValue("1234.5", "amount", "id_ID")).toBe("1.234,50");
  expect(formatValue("1234.5", "amount", "en_US")).toBe("1,234.50");
  expect(formatValue("2026-12-13", "date", "id_ID")).toBe("13 Des 2026");
  expect(formatValue("2026-12-13", "date", "en_US")).toBe("Dec 13, 2026");
});
test("entries, fields and table cells print in the language passed to the renderer", () => {
  const doc = starter(),
    row = sample(doc);
  row["amount_total"] = "1234567.89";
  const text = (locale: string) =>
    paginate(doc.layout, row, locale)
      .map((p) => p.textContent)
      .join(" ");
  const indonesian = text("id_ID"),
    english = text("en_US");
  expect(indonesian).toContain("1.234.567,89");
  expect(english).toContain("1,234,567.89");
  expect(indonesian).toContain("450.000,00");
  expect(english).toContain("450,000.00");
  expect(indonesian).toContain("12 Des 2026");
  expect(english).toContain("Dec 12, 2026");
});
test("two editors with different languages format their own canvas", async () => {
  const [indonesian, english] = await Promise.all([browse(undefined, "id_ID"), browse(undefined, "en_US")]);
  for (const editor of [indonesian, english]) {
    editor.host.querySelector<HTMLButtonElement>('[aria-label="Custom layouts"]')!.click();
    await editor.open();
  }
  const idText = indonesian.host.querySelector(".rd-sheet")!.textContent!,
    enText = english.host.querySelector(".rd-sheet")!.textContent!;
  expect(idText).toContain("1.475.000,00");
  expect(idText).toContain("12 Des 2026");
  expect(idText).not.toContain("1,475,000.00");
  expect(enText).toContain("1,475,000.00");
  expect(enText).toContain("Dec 12, 2026");
  expect(enText).not.toContain("1.475.000,00");
  indonesian.editor.dispose();
  english.editor.dispose();
});
test("a printed layout uses the user's language from the shell to the preview", async () => {
  const doc = starter("sale.order");
  doc.layout.blocks = [
    block("field", 12, 40, 120, 10, { field: "amount_total", format: "amount" }),
    block("field", 12, 56, 60, 10, { field: "date_order", format: "date" }),
  ];
  const version = { ...rev, target: doc.target, series: doc.series };
  const call = vi.fn(async (model: string, method: string) => {
    if (method === "erp_print_layouts") return [version];
    if (model === "report.design" && method === "read")
      return [{ ...version, company_id: [9, "Contoh"], layout: JSON.stringify(doc.layout) }];
    if (method === "fields_get") return { amount_total: { type: "monetary" }, date_order: { type: "date" } };
    if (method === "read") return [{ id: 1, amount_total: "1234567.89", date_order: "2026-12-13" }];
    throw new Error(model + "." + method);
  });
  Object.defineProperty(document, "adoptedStyleSheets", { configurable: true, value: [] });
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", {
    configurable: true,
    value(this: HTMLDialogElement) {
      this.setAttribute("open", "");
    },
  });
  const [print] = await reports({ call } as unknown as RpcClient, 9, doc.target, "id_ID");
  await print!.render([1]);
  const dialog = document.querySelector(".rd-preview")!;
  expect(dialog.textContent).toContain("1.234.567,89");
  expect(dialog.textContent).toContain("13 Des 2026");
  expect(dialog.textContent).not.toContain("1,234,567.89");
});
test("a receipt decoration formats custom fields in the user's language", async () => {
  const doc = starter("pos.receipt", "58");
  doc.layout.blocks.push(block("field", 3, 170, 24, 7, { field: "timestamp", format: "date" }));
  const version = { ...rev, target: doc.target, series: doc.series };
  const call = vi.fn(async (_model: string, method: string, args: Record<string, unknown>) => {
    expect(args["context"]).toEqual({ allowed_company_ids: [9] });
    return method === "read"
      ? [{ ...version, layout: JSON.stringify(doc.layout), company_id: [9, "Contoh"] }]
      : [version];
  });
  const decorate = await receipt({ call } as unknown as RpcClient, 9, "id_ID");
  const paper = document.createElement("article");
  decorate!(paper, 58, { timestamp: "2026-12-13" });
  expect(paper.textContent).toContain("13 Des 2026");
  const english = document.createElement("article");
  (await receipt({ call } as unknown as RpcClient, 9, "en_US"))!(english, 58, { timestamp: "2026-12-13" });
  expect(english.textContent).toContain("Dec 13, 2026");
});
