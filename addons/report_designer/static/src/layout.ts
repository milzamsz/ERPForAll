/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { clientLanguage, languageTag } from "@erpforall/client";
export const papers = { A4: [210, 297], A5: [148, 210], Letter: [216, 279], "80": [80, 200], "58": [58, 200] } as const;
export type Paper = keyof typeof papers;
export type Kind = "text" | "field" | "image" | "line" | "box" | "table" | "barcode" | "qr" | "page" | "receipt";
export type Format = "plain" | "amount" | "number" | "date" | "upper";
export interface Column {
  field: string;
  title: string;
  weight: number;
  format: Format;
}
export interface Block {
  id: string;
  type: Kind;
  x: number;
  y: number;
  w: number;
  h: number;
  text: string;
  field: string;
  size: number;
  color: string;
  fill: string;
  font: "sans" | "serif" | "mono";
  bold: boolean;
  italic: boolean;
  align: "left" | "right" | "center";
  format: Format;
  locked: boolean;
  hidden: boolean;
  when: string;
  repeat: "all" | "first" | "last";
  columns: Column[];
}
export interface Layout {
  schema: 1;
  paper: Paper;
  landscape: boolean;
  blocks: Block[];
}
export type Row = Record<string, unknown>;
export interface Doc {
  name: string;
  target: string;
  series: string;
  revision: number;
  layout: Layout;
}
export const thermal = (l: Layout) => l.paper === "58" || l.paper === "80";
export function page(l: Layout): { w: number; h: number } {
  const [w, h] = papers[l.paper];
  return l.landscape ? { w: h, h: w } : { w, h };
}
export const round = (n: number) => Math.round(n * 10) / 10;
export function fit(b: Block, l: Layout): Block {
  const { w, h } = page(l);
  b.w = round(Math.max(1, Math.min(b.w, w)));
  b.h = round(Math.max(0.3, Math.min(b.h, h)));
  b.x = round(Math.max(0, Math.min(b.x, w - b.w)));
  b.y = round(Math.max(0, Math.min(b.y, h - b.h)));
  return b;
}
export const targets = {
  "sale.order": ["Quotation", "date_order", "order_line", "product_uom_qty"],
  "purchase.order": ["Purchase order", "date_order", "order_line", "product_qty"],
  "account.move": ["Invoice", "invoice_date", "invoice_line_ids", "quantity"],
  "res.partner": ["Contact sheet", "create_date", "", ""],
  "pos.receipt": ["POS receipt", "timestamp", "", ""],
} as const;
export const receiptFields = ["storeName", "registerCode", "receiptNumber", "cashierName", "timestamp"];
export const modelKey = /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$/;
export const fieldKey = /^[a-z][a-z0-9_]*$/;
const id = () => crypto.randomUUID();
export function block(type: Kind, x: number, y: number, w: number, h: number, props: Partial<Block> = {}): Block {
  return {
    id: id(),
    type,
    x,
    y,
    w,
    h,
    text: "",
    field: "",
    size: 10,
    color: "#172b3d",
    fill: "transparent",
    font: "sans",
    bold: false,
    italic: false,
    align: "left",
    format: "plain",
    locked: false,
    hidden: false,
    when: "",
    repeat: "all",
    columns: [],
    ...props,
  };
}
export function starter(target = "sale.order", paper: Paper = "A4"): Doc {
  const meta = targets[target as keyof typeof targets];
  const title = meta?.[0] ?? "Document";
  const layout: Layout = { schema: 1, paper, landscape: false, blocks: [] };
  const { w, h } = page(layout);
  const nodes = layout.blocks;
  const accent = "#12665f",
    dim = "#526878";
  if (thermal(layout)) {
    nodes.push(
      block("field", 3, 5, w - 6, 8, { field: "storeName", align: "center", bold: true, size: 12 }),
      block("text", 3, 15, w - 6, 6, { text: "CUSTOMER RECEIPT", align: "center", size: 8, font: "mono" }),
      block("line", 3, 23, w - 6, 0.3),
      block("receipt", 0, 27, w, 100, { locked: true }),
      block("text", 3, 132, w - 6, 9, { text: "Thank you for your visit", align: "center", bold: true, size: 9 }),
      block("qr", round((w - 26) / 2), 145, 26, 26, { field: "receiptNumber" }),
      block("field", 3, 174, w - 6, 7, { field: "receiptNumber", align: "center", size: 8, font: "mono" }),
    );
    return { name: "Counter receipt · " + paper + " mm", target: "pos.receipt", series: paper, revision: 0, layout };
  }
  const custom = !meta || !meta[2];
  const m = 12,
    right = w - m;
  nodes.push(
    block("box", m, 12, 8, 8, { fill: accent }),
    block("text", 23, 12, w - 74, 8, { text: "YOUR COMPANY", bold: true, color: accent, size: 11 }),
    block("page", w - 56, 12, 44, 7, { align: "right", size: 9, color: dim }),
    block("line", m, 26, w - 24, 0.4, { color: accent }),
    block("text", m, 33, w - 24, 15, { text: title, bold: true, size: 26 }),
    block("field", m, 51, w - 24, 10, { field: custom ? "display_name" : "name", color: accent, bold: true, size: 14 }),
  );
  if (!custom) {
    const money: Partial<Block> = { format: "amount", align: "right" };
    nodes.push(
      block("text", m, 70, w / 2 - 14, 5, { text: "PREPARED FOR", bold: true, size: 8, color: dim }),
      block("field", m, 77, w / 2 - 13, 13, { field: "partner_id", size: 11, bold: true }),
      block("text", w / 2, 70, w / 2 - m, 5, { text: "ISSUE DATE", bold: true, size: 8, color: dim, align: "right" }),
      block("field", w / 2, 77, w / 2 - m, 9, { field: meta[1], size: 11, format: "date", align: "right" }),
      block("table", m, 94, w - 24, h - 171, {
        field: meta[2],
        fill: accent,
        color: "#ffffff",
        size: 9,
        columns: [
          { field: "name", title: "Description", weight: 45, format: "plain" },
          { field: meta[3], title: "Qty", weight: 10, format: "number" },
          { field: "price_unit", title: "Unit price", weight: 22, format: "amount" },
          { field: "price_subtotal", title: "Amount", weight: 23, format: "amount" },
        ],
      }),
      ...["Subtotal", "Tax", "Total"].flatMap((label, i) => {
        const y = h - 71 + i * 10,
          bold = i === 2;
        return [
          block("text", w - 109, y, 42, 9, { text: label, bold, align: "right", repeat: "last" }),
          block("field", w - 65, y, 53, 9, {
            ...money,
            field: ["amount_untaxed", "amount_tax", "amount_total"][i]!,
            bold,
            repeat: "last",
          }),
        ];
      }),
    );
  } else if (target === "res.partner") {
    nodes.push(
      ...["email", "phone", "street", "city", "country_id"].flatMap((f, i) => [
        block("text", 12, 70 + 15 * i, 34, 11, { text: f.split("_")[0]!.toUpperCase(), size: 8, color: dim }),
        block("field", 48, 70 + 15 * i, w - 60, 11, { field: f }),
      ]),
    );
  }
  nodes.push(
    block("line", 12, h - 25, right - 12, 0.3, { color: "#acbac4" }),
    block("text", 12, h - 20, w - 24, 9, { text: "Thank you for your business.", size: 9, color: dim }),
  );
  return { name: title, target, series: id(), revision: 0, layout };
}

const formats = ["plain", "amount", "number", "date", "upper"];
const colour = /^#[a-f\d]{6}$/i;
// Live previews can render a block before the whole layout is validated.
export function rasterSource(text: string): string {
  const invalid = "Choose an embedded PNG or JPEG logo.";
  if (typeof text !== "string" || text.length > 512000) throw new Error(invalid);
  const match = /^data:image\/(png|jpeg);base64,([A-Za-z0-9+/]+={0,2})$/.exec(text);
  if (!match || match[2]!.length % 4 !== 0) throw new Error(invalid);
  const bytes = atob(match[2]!);
  if (match[1] === "png" && bytes.startsWith("\x89PNG\r\n\x1a\n")) return "data:image/png;base64," + btoa(bytes);
  if (match[1] === "jpeg" && bytes.startsWith("\xff\xd8\xff")) return "data:image/jpeg;base64," + btoa(bytes);
  throw new Error(invalid);
}
const oneOf = (s: unknown, choices: string[]) => typeof s === "string" && choices.includes(s);
const validKey = (f: string, roll: boolean) =>
  typeof f === "string" && (f === "" || (roll ? receiptFields.includes(f) : fieldKey.test(f)));
const between = (x: number, a: number, b: number) => Number.isFinite(x) && x >= a && x <= b;
export function validate(l: Layout): void {
  const fail = (msg: string) => {
    throw new Error(msg);
  };
  if (
    !l ||
    l.schema !== 1 ||
    !Object.hasOwn(papers, l.paper) ||
    typeof l.landscape !== "boolean" ||
    !Array.isArray(l.blocks) ||
    !l.blocks.length ||
    l.blocks.length > 150 ||
    new TextEncoder().encode(JSON.stringify(l)).length > 512000
  )
    fail("Use a valid layout with 1–150 blocks up to 512 KB.");
  const { w, h } = page(l),
    roll = thermal(l);
  const locked = l.blocks.filter((b) => b.type === "receipt"),
    body = locked[0];
  if (
    (roll && l.landscape) ||
    locked.length !== Number(roll) ||
    l.blocks.filter((b) => b.type === "table").length > Number(!roll)
  ) {
    fail("Keep the receipt detail on thermal paper and use at most one repeating table on a report.");
  }
  const ids = new Set<string>();
  for (const b of l.blocks) {
    if (
      !b ||
      typeof b.id !== "string" ||
      !/^[a-zA-Z0-9-]{1,64}$/.test(b.id) ||
      ids.has(b.id) ||
      !oneOf(b.type, ["text", "field", "line", "box", "image", "qr", "barcode", "table", "receipt", "page"]) ||
      ![b.locked, b.hidden, b.italic, b.bold].every((x) => typeof x === "boolean") ||
      !oneOf(b.align, ["left", "center", "right"]) ||
      !oneOf(b.font, ["sans", "serif", "mono"]) ||
      !oneOf(b.format, formats) ||
      !oneOf(b.repeat, ["first", "last", "all"]) ||
      !between(b.size, 5, 90) ||
      !between(b.x, 0, w) ||
      !between(b.y, 0, h) ||
      !between(b.w, 1, w) ||
      !between(b.h, 0.3, h) ||
      b.x + b.w > w + 0.001 ||
      b.y + b.h > h + 0.001 ||
      !colour.test(b.color) ||
      (b.fill !== "transparent" && !colour.test(b.fill)) ||
      !validKey(b.field, roll) ||
      !validKey(b.when, roll) ||
      typeof b.text !== "string" ||
      (b.type !== "image" && b.text.length > 4000) ||
      !Array.isArray(b.columns) ||
      b.columns.length > 10
    )
      fail("Check block sizes, colors, styles and data bindings.");
    if (b.type === "image") rasterSource(b.text);
    ids.add(b.id);
    if ((b.type === "field" || b.type === "table") && !b.field) fail("Choose a data field.");
    if (
      b.type === "table" &&
      (!b.columns.length ||
        b.h < (b.size * 0.48 + 3) * 2 ||
        b.repeat !== "all" ||
        b.columns.some(
          (c) =>
            !fieldKey.test(c.field) ||
            typeof c.title !== "string" ||
            c.title.length > 100 ||
            !between(c.weight, 1, 200) ||
            !oneOf(c.format, formats),
        ))
    )
      fail("Check the table columns and allow room for at least one row.");
    if (body && b !== body && b.y < body.y + body.h && b.y + b.h > body.y + 0.001)
      fail("Keep the receipt detail clear. Place blocks above or below it.");
    if (body === b && (!b.locked || b.hidden || b.when || b.x !== 0 || b.w !== w))
      fail("Receipt detail must stay visible at full width.");
  }
}
export function parseLayout(raw: string): Layout {
  if (raw.length > 512000) throw new Error("Layout exceeds 512 KB.");
  const layout = JSON.parse(raw) as Layout;
  validate(layout);
  return layout;
}
export function sample(doc: Doc): Row {
  const lines = [
    ["Design review", 2, 450000],
    ["Materials", 4, 125000],
    ["Delivery", 1, 75000],
  ].map(([name, qty, unit]) => ({
    name,
    product_uom_qty: qty,
    product_qty: qty,
    quantity: qty,
    price_unit: unit,
    price_subtotal: Number(qty) * Number(unit),
  }));
  return {
    name: "SO-2026-0042",
    display_name: "PT Contoh Nusantara",
    email: "contact@erpforall.example.id",
    phone: "+62 000 0000",
    street: "Jl. Contoh 10",
    city: "Jakarta",
    country_id: [1, "Indonesia"],
    partner_id: [1, "PT Contoh Nusantara"],
    date_order: "2026-12-12",
    invoice_date: "2026-12-12",
    order_line: lines,
    invoice_line_ids: lines,
    amount_untaxed: 1475000,
    amount_tax: 0,
    amount_total: 1475000,
    storeName: "Contoh",
    registerCode: "01",
    receiptNumber: "POS-0042",
    cashierName: "Demo",
    timestamp: "12 Dec 2026",
    ...(doc.target === "purchase.order"
      ? { name: "PO-0042" }
      : doc.target === "account.move"
        ? { name: "INV-0042" }
        : {}),
  };
}
interface Formatters {
  amount: Intl.NumberFormat;
  quantity: Intl.NumberFormat;
  date: Intl.DateTimeFormat;
}
// One formatter set per application language, never one shared formatter that would keep the first
// language of the session. A layout printed in one language cannot change the next one.
const formatters = new Map<string, Formatters>();
function formattersFor(locale: string | undefined): Formatters {
  const tag = languageTag(locale ?? clientLanguage());
  let set = formatters.get(tag);
  if (!set) {
    set = {
      amount: new Intl.NumberFormat(tag, { minimumFractionDigits: 2, maximumFractionDigits: 2 }),
      quantity: new Intl.NumberFormat(tag, { maximumFractionDigits: 6 }),
      date: new Intl.DateTimeFormat(tag, { dateStyle: "medium", timeZone: "UTC" }),
    };
    formatters.set(tag, set);
  }
  return set;
}
/** `locale` is the application language (a `res.lang` code such as `id_ID`); it is normalised to the
 *  tag form Intl expects. A caller without one gets the client's selected language, the same fallback
 *  `t` uses, so a value never follows the browser's language. An explicit invalid tag fails inside
 *  Intl instead of falling back to that default. */
export function formatValue(raw: unknown, format: Format, locale?: string): string {
  if (raw == null || raw === false) return "";
  const v = Array.isArray(raw) ? raw[1] : raw;
  if (typeof v !== "string" && typeof v !== "number" && typeof v !== "boolean") return "";
  const s = String(v);
  if (format === "upper") return s.toUpperCase();
  if (format === "date" && /^\d{4}-\d\d-\d\d/.test(s))
    return formattersFor(locale).date.format(new Date(s.slice(0, 10) + "T00:00:00Z"));
  if ((format === "amount" || format === "number") && /^-?\d+(?:\.\d+)?$/.test(s)) {
    const f = formattersFor(locale);
    // Intl accepts decimal strings without the intermediate loss of precision of Number(s).
    return (format === "amount" ? f.amount : f.quantity).format(s as `${number}`);
  }
  return s;
}
