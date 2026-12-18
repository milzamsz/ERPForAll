/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import qr from "qrcode-generator";
import JsBarcode from "jsbarcode";
import { button, el, icon } from "@erpforall/client";
import { formatValue, page, rasterSource, thermal, validate, type Block, type Layout, type Row } from "./layout.js";

export const mm = (n: number) => n + "mm";
export function position(node: HTMLElement, b: Pick<Block, "x" | "y" | "w" | "h">): void {
  Object.assign(node.style, { left: mm(b.x), top: mm(b.y), width: mm(b.w), height: mm(b.h) });
}
const fonts = { sans: "Arial, sans-serif", serif: "Georgia, serif", mono: "ui-monospace, monospace" };
const encoder = new TextEncoder();
function code(text: string, isQR: boolean): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", text);
  if (isQR) {
    const bytes = encoder.encode(text);
    if (bytes.length > 512) throw new Error("QR codes accept up to 512 bytes.");
    const matrix = qr(0, "M");
    matrix.addData(String.fromCharCode(...bytes), "Byte");
    matrix.make();
    const n = matrix.getModuleCount();
    svg.setAttribute("viewBox", `-4 -4 ${n + 8} ${n + 8}`);
    const path = document.createElementNS(ns, "path");
    let data = "";
    for (let y = 0; y < n; y++) for (let x = 0; x < n; x++) if (matrix.isDark(y, x)) data += `M${x},${y}h1v1h-1z`;
    path.setAttribute("d", data);
    path.setAttribute("fill", "#000");
    svg.append(path);
  } else {
    if (!/^[\x20-\x7e]{1,80}$/.test(text)) throw new Error("Use 1–80 printable ASCII characters for Code 128.");
    JsBarcode(svg, text, { format: "CODE128", displayValue: false, width: 2, height: 64, margin: 20 });
    svg.setAttribute("preserveAspectRatio", "none");
  }
  return svg;
}
function rowsPerPage(b: Block): number {
  return Math.max(1, Math.floor(b.h / (b.size * 0.48 + 3)) - 1);
}
function table(b: Block, rows: Row[], locale?: string): HTMLElement {
  const grid = el("table", undefined, "rd-data");
  const head = grid.createTHead().insertRow();
  head.style.background = b.fill === "transparent" ? "#1e3443" : b.fill;
  head.style.color = b.color;
  const total = b.columns.reduce((n, c) => n + c.weight, 0);
  for (const c of b.columns) {
    const th = el("th", c.title);
    th.style.width = (c.weight * 100) / total + "%";
    th.style.textAlign = c.format === "amount" || c.format === "number" ? "right" : "left";
    head.append(th);
  }
  const body = grid.createTBody();
  for (const row of rows) {
    const tr = body.insertRow();
    b.columns.forEach((c, i) => {
      const td = tr.insertCell();
      td.style.textAlign = head.cells[i]!.style.textAlign;
      if (c.format === "plain" || c.format === "upper") td.className = "rd-description";
      td.textContent = formatValue(row[c.field], c.format, locale);
    });
  }
  return grid;
}
function mockReceipt(): HTMLElement {
  const box = el("section", undefined, "rd-detail");
  for (const [a, b] of [
    ["POS-0042", "12 Dec"],
    ["Filter coffee × 2", "64,000"],
    ["Pastry × 1", "32,000"],
    ["Subtotal", "96,000"],
    ["Tax", "0"],
    ["TOTAL", "96,000"],
    ["Card", "96,000"],
    ["Change", "0"],
  ] as const) {
    const row = el("div");
    row.append(el("span", a), el("span", b));
    box.append(row);
  }
  return box;
}
export function draw(b: Block, row: Row, index = 1, count = 1, locale?: string, detail?: Row[]): HTMLElement {
  const node = el("div", undefined, "rd-block rd-" + b.type);
  node.dataset["id"] = b.id;
  position(node, b);
  const data = b.field ? formatValue(row[b.field], b.format, locale) : b.text;
  Object.assign(node.style, {
    fontFamily: fonts[b.font],
    fontSize: b.size + "pt",
    fontWeight: b.bold ? "700" : "400",
    fontStyle: b.italic ? "italic" : "normal",
    textAlign: b.align,
    color: b.color,
    backgroundColor: b.type === "table" ? "transparent" : b.fill,
  });
  if (b.type === "image") {
    const img = el("img");
    img.alt = "Logo";
    img.src = rasterSource(b.text);
    node.append(img);
  } else if (b.type === "barcode" || b.type === "qr") {
    if (data) node.append(code(data, b.type === "qr"));
  } else if (b.type === "line") node.style.backgroundColor = b.color;
  else if (b.type === "table")
    node.append(
      table(
        b,
        detail ?? (Array.isArray(row[b.field]) ? (row[b.field] as Row[]).slice(0, rowsPerPage(b)) : []),
        locale,
      ),
    );
  else if (b.type === "receipt") node.append(mockReceipt());
  else if (b.type !== "box") node.textContent = b.type === "page" ? `${index} / ${count}` : data;
  return node;
}
function visible(b: Block, row: Row): boolean {
  return !b.hidden && (!b.when || !!row[b.when]);
}
export function sheet(l: Layout): HTMLElement {
  const node = el("article", undefined, "rd-sheet");
  const { w, h } = page(l);
  node.style.width = mm(w);
  node.style.height = mm(h);
  node.dataset["paper"] = l.paper + (l.landscape ? "-wide" : "");
  return node;
}

// Measure in print units, without the editor zoom. One layout pass for the table
// allows wrapped descriptions and keeps each line and its amount on the same sheet.
function splitTable(l: Layout, b: Block, lines: Row[], locale?: string): Row[][] {
  if (!lines.length) return [[]];
  const container = sheet(l);
  container.setAttribute("aria-hidden", "true");
  Object.assign(container.style, {
    visibility: "hidden",
    position: "fixed",
    top: "0",
    left: "0",
    pointerEvents: "none",
  });
  const frame = draw(b, {}, 1, 1, locale, lines);
  container.append(frame);
  document.body.append(container);
  try {
    const heights = Array.from(frame.querySelectorAll("tr"), (tr) => tr.getBoundingClientRect().height);
    const room = frame.getBoundingClientRect().height - (heights[0] ?? 0) - 1;
    const groups: Row[][] = [];
    const limit = rowsPerPage(b);
    let page: Row[] = [];
    let used = 0;
    for (const [i, row] of lines.entries()) {
      const height = heights[i + 1] ?? 0;
      if (height > 0 && height > room)
        throw new Error("A detail row cannot fit on one page. Enlarge the table or widen its text column.");
      if (page.length && (page.length === limit || (height > 0 && used + height > room))) {
        groups.push(page);
        page = [];
        used = 0;
      }
      page.push(row);
      used += height;
    }
    return [...groups, page];
  } finally {
    container.remove();
  }
}

export function paginate(l: Layout, row: Row, locale?: string): HTMLElement[] {
  validate(l);
  const detail = l.blocks.find((b) => b.type === "table" && visible(b, row));
  const lines = detail ? row[detail.field] : [];
  if (!Array.isArray(lines)) throw new Error("A table needs a one-to-many field.");
  const chunks = detail ? splitTable(l, detail, lines, locale) : [[]];
  const n = chunks.length;
  if (n > 100) throw new Error("Print a smaller selection of up to 100 pages.");
  return Array.from({ length: n }, (_, i) => {
    const node = sheet(l);
    for (const b of l.blocks) {
      if (!visible(b, row) || (b.repeat === "first" && i > 0) || (b.repeat === "last" && i !== n - 1)) continue;
      const part = draw(b, row, i + 1, n, locale, chunks[i]);
      node.append(part);
    }
    return node;
  });
}

// Custom blocks live outside the unmodified, variable-height native receipt.
// No template can cover the amounts, duplicate banner, vouchers or refund metadata.
export function decorateReceipt(l: Layout, paper: HTMLElement, data: Row, locale?: string): void {
  if (!thermal(l)) throw new Error("Expected a thermal template.");
  const body = l.blocks.find((b) => b.type === "receipt")!;
  const side = (above: boolean) => {
    const band = el("div", undefined, "rd-receipt-band");
    const offset = above ? 0 : body.y + body.h;
    let bottom = 0;
    for (const b of l.blocks) {
      if (b === body || b.y < body.y !== above || !visible(b, data)) continue;
      const node = draw(b, data, 1, 1, locale);
      node.style.left = (b.x * 100) / page(l).w + "%";
      node.style.width = (b.w * 100) / page(l).w + "%";
      node.style.top = mm(b.y - offset);
      bottom = Math.max(bottom, b.y + b.h - offset);
      band.append(node);
    }
    band.style.height = mm(above && bottom ? body.y : bottom);
    return band;
  };
  const before = side(true),
    after = side(false);
  paper.prepend(before);
  paper.append(after);
}
export function preview(docName: string, layout: Layout, rows: Row[], locale?: string): void {
  if (!rows.length) throw new Error("No readable records selected.");
  const pages: HTMLElement[] = [];
  for (const row of rows) {
    pages.push(...paginate(layout, row, locale));
    if (pages.length > 100) throw new Error("Select fewer records. Maximum 100 pages.");
  }
  const dialog = el("dialog", undefined, "rd-preview");
  dialog.setAttribute("aria-label", "Print preview");
  const bar = el("header"),
    body = el("div", undefined, "rd-proof");
  const print = button("Print / Save PDF", () => window.print(), "rd-primary");
  print.prepend(icon("printer"));
  const close = button("Close", () => dialog.close());
  bar.append(
    el("strong", docName),
    el("span", pages.length + " " + (pages.length === 1 ? "page" : "pages")),
    print,
    close,
  );
  body.append(...pages);
  dialog.append(bar, body);
  document.body.append(dialog);
  // The browser prints modal dialogs in a separate top layer. Named page
  // rules on descendants alone can fall back to the operating system paper.
  const size = page(layout);
  const style = new CSSStyleSheet();
  style.replaceSync("@page { size: " + mm(size.w) + " " + mm(size.h) + "; margin: 0; }");
  document.adoptedStyleSheets.push(style);
  dialog.addEventListener(
    "close",
    () => {
      document.adoptedStyleSheets = document.adoptedStyleSheets.filter((s) => s !== style);
      dialog.remove();
    },
    { once: true },
  );
  dialog.showModal();
  print.disabled = true;
  void Promise.all([document.fonts?.ready, ...Array.from(body.querySelectorAll("img"), (img) => img.decode())])
    .then(() => {
      if (!dialog.isConnected) return;
      for (const n of body.querySelectorAll<HTMLElement>(".rd-block, .rd-data td, .rd-data th")) {
        if (n.scrollWidth > n.clientWidth + 1 || n.scrollHeight > n.clientHeight + 1) {
          n.classList.add("rd-overflow");
          bar.append(
            el("span", "Content exceeds its frame. Enlarge the highlighted block before printing.", "rd-warning"),
          );
          return;
        }
      }
      print.disabled = false;
    })
    .catch(() => bar.append(el("span", "Image could not be loaded.", "rd-warning")));
}
