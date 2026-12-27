/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Unified POS receipt & kitchen ticket document model and 58mm / 80mm thermal HTML renderer.
 * Values come strictly from ERP (`receipt_v1` / accepted quote) with masked member card numbers.
 */
import {displayLines} from "./offline-pricing.js";
import { el, t } from "@erpforall/client";
import { Decimal, formatMoney } from "./decimal.js";
import type { CatalogPaymentMethod, OrderState, QuotedLine, ReceiptResponse } from "./wire.js";

import type { PosOrderLineRecord } from "./api.js";

export interface ReturnItem {
  id: number;
  name: string;
  remaining: Decimal;
  wholeSets: boolean;
  lines: { id: number; units: Decimal }[];
}

/** Keep the ERP receipt line IDs behind each return input so a whole-set return stays balanced. */
export function returnItems(records: readonly PosOrderLineRecord[], priced: readonly QuotedLine[]): ReturnItem[] {
  const groups = new Map<string, ReturnItem>();
  const saved = new Map(priced.map(line => [line.key, line]));
  const items: ReturnItem[] = [];
  for (const line of records) {
    const group = saved.get(line.key)?.bundle_group;
    const remaining = Decimal.parse(line.qty).sub(Decimal.parse(line.returned_qty)).max(Decimal.ZERO);
    if (!group || group.returns === "component") {
      const name = group ? `${group.name} — ${line.name}` : line.name;
      items.push({ id: line.id, name: line.is_gift ? `[${t("Gift")}] ${name}` : name,
        remaining, wholeSets: false, lines: [{ id: line.id, units: Decimal.ONE }] });
      continue;
    }
    const units = Decimal.parse(line.qty).div(Decimal.parse(group.qty));
    const sets = remaining.div(units);
    let entry = groups.get(group.key);
    if (!entry) {
      entry = { id: line.id, name: group.name, remaining: sets, wholeSets: true, lines: [] };
      groups.set(group.key, entry);
      items.push(entry);
    }
    entry.remaining = entry.remaining.min(sets);
    entry.lines.push({ id: line.id, units });
  }
  return items;
}

import type { ReceiptDecorator } from "@erpforall/client";
export type PaperWidthMm = 58 | 80;

/** The user's wall clock as slips print it: YYYY-MM-DD HH:MM:SS. */
export function printedAt(timeZone: string, at = new Date()): string {
  const parts = new Map<string, string>(new Intl.DateTimeFormat("en-US", {
    timeZone, hourCycle: "h23", year: "numeric", month: "2-digit", day: "2-digit",
    hour: "2-digit", minute: "2-digit", second: "2-digit",
  }).formatToParts(at).map(part => [part.type, part.value]));
  const join = (types: readonly string[], separator: string) => types.map(type => parts.get(type)).join(separator);
  return `${join(["year", "month", "day"], "-")} ${join(["hour", "minute", "second"], ":")}`;
}

// Browser presentation follows duplicate copies, but never enters serialized device jobs or receipt hashes.
const decoration = Symbol("receipt decoration");
export interface ReceiptDocument {
  readonly [decoration]?: ReceiptDecorator;
  readonly storeName: string;
  readonly registerCode: string;
  readonly receiptNumber: string;
  readonly referenceKey: string;
  readonly cashierName: string;
  readonly timestamp: string;
  /** "bill" is what a guest reads before paying, not a proof of payment. */
  readonly state: OrderState | "offline_pending" | "test" | "bill";
  readonly duplicate: boolean;
  readonly duplicateReason?: string;
  readonly duplicateAt?: string;
  readonly originalReceipt?: string;
  readonly maskedMemberCard?: string;
  readonly rounding: string;
  readonly currencySymbol: string;
  readonly currencyPosition?: "before" | "after";
  readonly locale: string;
  readonly lines: readonly QuotedLine[];
  readonly subtotal: string;
  readonly discount: string;
  readonly tax: string;
  readonly total: string;
  readonly change: string;
  readonly cashRounding?: string;
  readonly payments: readonly { readonly label: string; readonly amount: string }[];
  readonly issuedVoucherCode?: string;
  /** Set when the document hands over a voucher and sells nothing. */
  readonly issuedVoucher?: { readonly value: string; readonly expires: string };
}

export function maskMemberCard(cardNumber: string | null | undefined): string | undefined {
  if (!cardNumber) return undefined;
  const trimmed = cardNumber.trim();
  if (trimmed.length <= 4) return "****";
  return `${"*".repeat(Math.min(8, trimmed.length - 4))}${trimmed.slice(-4)}`;
}

export function buildReceiptDocument(input: {
  decorate?: ReceiptDecorator;
  storeName: string;
  registerCode: string;
  cashierName: string;
  referenceKey: string;
  receipt: ReceiptResponse;
  paymentMethods: readonly CatalogPaymentMethod[];
  timestamp?: string;
  currencySymbol?: string;
  currencyPosition?: "before" | "after";
  locale?: string;
  originalReceipt?: string;
  memberCard?: string | null;
  issuedVoucherCode?: string;
}): ReceiptDocument {
  const methodNames = new Map<number, string>();
  for (const m of input.paymentMethods) methodNames.set(m.id, m.name);

  let subtotal = Decimal.ZERO;
  for (const l of displayLines(input.receipt.lines)) {
    if (!l.is_gift) {
      subtotal = subtotal.add(Decimal.parse(l.qty).mul(Decimal.parse(l.unit_price)));
    }
  }

  return {
    ...(input.decorate ? { [decoration]: input.decorate } : {}),
    storeName: input.storeName,
    registerCode: input.registerCode,
    receiptNumber: input.receipt.receipt,
    referenceKey: input.referenceKey,
    cashierName: input.cashierName,
    timestamp: input.timestamp ?? input.receipt.business_date,
    state: input.receipt.state,
    duplicate: false,
    ...(input.originalReceipt ? { originalReceipt: input.originalReceipt } : {}),
    ...(input.memberCard ? { maskedMemberCard: maskMemberCard(input.memberCard) } : {}),
    rounding: input.receipt.rounding,
    currencySymbol: input.currencySymbol ?? "Rp",
    currencyPosition: input.currencyPosition,
    locale: input.locale ?? "id-ID",
    lines: input.receipt.lines,
    subtotal: subtotal.normalize().toString(),
    discount: input.receipt.discount,
    tax: input.receipt.tax,
    total: input.receipt.signed_total,
    change: input.receipt.change,
    ...(input.receipt.cash_rounding !== undefined ? { cashRounding: input.receipt.cash_rounding } : {}),
    payments: input.receipt.payments.map(p => ({
      label: methodNames.get(p.method_id) ?? `#${p.method_id}`,
      amount: p.amount,
    })),
    ...(input.issuedVoucherCode ? { issuedVoucherCode: input.issuedVoucherCode } : {}),
  };
}

export function buildTestReceiptDocument(storeName: string, registerCode: string, cashierName: string, timeZone: string, decorate?: ReceiptDecorator): ReceiptDocument {
  return {
    ...(decorate ? { [decoration]: decorate } : {}),
    storeName,
    registerCode,
    receiptNumber: "TEST-PRINT-0001",
    referenceKey: "test-print",
    cashierName,
    timestamp: printedAt(timeZone),
    state: "test",
    duplicate: false,
    rounding: "1",
    currencySymbol: "Rp",
    locale: "id-ID",
    lines: [
      {
        key: "test-1",
        product_id: 1,
        name: "TEST ITEM · Kopi Sangrai Nusantara 200 g (Sample Long Name)",
        uom_id: 1,
        qty: "2",
        unit_price: "50000",
        discount: "10000",
        net: "90000",
        tax: "0",
        total: "90000",
        is_gift: false,
      },
    ],
    subtotal: "100000",
    discount: "10000",
    tax: "0",
    total: "90000",
    change: "10000",
    payments: [{ label: t("Cash"), amount: "100000" }],
  };
}

/** Deterministic content hash (FNV-1a 64-bit hex) for idempotent print job verification. */
export function receiptContentHash(doc: ReceiptDocument, widthMm: PaperWidthMm): string {
  const canonical = JSON.stringify({ widthMm, doc });
  let h = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (let i = 0; i < canonical.length; i++) {
    h ^= BigInt(canonical.charCodeAt(i));
    h = (h * prime) & mask;
  }
  return h.toString(16).padStart(16, "0");
}

export function renderReceiptElement(doc: ReceiptDocument, widthMm: PaperWidthMm = 80): HTMLElement {
  const money = (v: string) => formatMoney(v, {
    locale: doc.locale,
    symbol: doc.currencySymbol,
    position: doc.currencyPosition,
    rounding: doc.rounding,
  });

  const paper = el("article", undefined, `pos-receipt-paper pos-paper-${widthMm}`);
  paper.setAttribute("data-paper-width", String(widthMm));
  paper.setAttribute("aria-label", `${t("Receipt")} ${doc.receiptNumber}`);

  if (doc.state === "test") {
    paper.append(el("div", t("*** TEST PRINT ***"), "pos-receipt-banner"));
  } else if (doc.state === "offline_pending") {
    paper.append(el("div", t("Pending sync").toUpperCase(), "pos-receipt-banner"));
  } else if (doc.state === "review") {
    paper.append(el("div", t("Awaiting manager review").toUpperCase(), "pos-receipt-banner"));
  } else if (doc.state === "bill") {
    paper.append(el("div", t("Bill, not a payment receipt").toUpperCase(), "pos-receipt-banner"));
  }
  if (doc.duplicate) {
    const dupText = `${t("DUPLICATE")}${doc.duplicateReason ? ` · ${doc.duplicateReason}` : ""}${doc.duplicateAt ? ` (${doc.duplicateAt})` : ""}`;
    paper.append(el("div", dupText, "pos-receipt-banner pos-receipt-duplicate"));
  }

  const head = el("header", undefined, "pos-receipt-head");
  head.append(
    el("h3", doc.storeName),
    el("div", `${doc.registerCode} · ${doc.timestamp}`, "pos-receipt-meta"),
    el("div", doc.receiptNumber, "pos-receipt-no"),
    el("div", `${t("Cashier")}: ${doc.cashierName}`, "pos-receipt-meta"),
    el("div", `Ref: ${doc.referenceKey}`, "pos-receipt-meta"),
  );
  if (doc.originalReceipt) {
    head.append(el("div", `${t("Original receipt")}: ${doc.originalReceipt}`, "pos-receipt-meta"));
  }
  if (doc.maskedMemberCard) {
    head.append(el("div", `${t("Member Card")}: ${doc.maskedMemberCard}`, "pos-receipt-meta"));
  }
  paper.append(head);

  if (doc.issuedVoucher) {
    const row = el("div", undefined, "pos-receipt-row pos-receipt-grand");
    row.append(el("span", t("Voucher value")), el("strong", money(doc.issuedVoucher.value), "pos-num"));
    paper.append(row);
    if (doc.issuedVoucher.expires) {
      paper.append(el("div", t("Valid through {date}", { date: doc.issuedVoucher.expires }), "pos-receipt-meta"));
    }
  }

  const items = el("div", undefined, "pos-receipt-items");
  for (const line of displayLines(doc.lines)) {
    const row = el("div", undefined, "pos-receipt-line");
    const title = el("div", line.is_gift ? `[${t("Gift")}] ${line.name}` : line.name, "pos-receipt-line-name");
    const detail = el("div", undefined, "pos-receipt-line-detail");
    detail.append(
      el("span", `${line.qty} × ${money(line.unit_price)}`),
      el("strong", money(line.total), "pos-num"),
    );
    row.append(title, detail);
    if (line.lot_name) row.append(el("div", line.lot_name, "pos-receipt-meta"));
    if (line.bundle_group) {
      for (const c of line.bundle_group.contents)
        row.append(el("div", `${c.qty} × ${c.name}`, "pos-receipt-meta"));
    }
    if (!Decimal.parse(line.discount).isZero()) {
      const disc = el("div", undefined, "pos-receipt-line-sub");
      disc.append(el("span", t("Discount")), el("span", `-${money(line.discount)}`, "pos-num"));
      row.append(disc);
    }
    items.append(row);
  }
  if (!doc.issuedVoucher) paper.append(items);

  const totals = el("div", undefined, "pos-receipt-totals");
  const addRow = (label: string, val: string, strong = false) => {
    const r = el("div", undefined, strong ? "pos-receipt-row pos-receipt-grand" : "pos-receipt-row");
    r.append(el("span", label), el(strong ? "strong" : "span", val, "pos-num"));
    totals.append(r);
  };
  addRow(t("Subtotal"), money(doc.subtotal));
  if (!Decimal.parse(doc.discount).isZero()) addRow(t("Discount"), `-${money(doc.discount)}`);
  if (!Decimal.parse(doc.tax).isZero()) addRow(t("Tax"), money(doc.tax));
  const adjustment = Decimal.parse(doc.cashRounding ?? "0");
  if (!adjustment.isZero()) {
    addRow(t("Total"), money(doc.total));
    addRow(t("Cash rounding"), money(doc.cashRounding!));
    addRow(t("Cash total"), money(Decimal.parse(doc.total).add(adjustment).toString()), true);
  } else {
    addRow(t("Total"), money(doc.total), true);
  }
  if (!doc.issuedVoucher) paper.append(totals);

  const tenders = el("div", undefined, "pos-receipt-tenders");
  for (const p of doc.payments) {
    const r = el("div", undefined, "pos-receipt-row");
    r.append(el("span", p.label), el("span", money(p.amount), "pos-num"));
    tenders.append(r);
  }
  if (!Decimal.parse(doc.change).isZero()) {
    const r = el("div", undefined, "pos-receipt-row");
    r.append(el("span", t("Change")), el("strong", money(doc.change), "pos-num"));
    tenders.append(r);
  }
  if (!doc.issuedVoucher) paper.append(tenders);

  if (doc.issuedVoucherCode) {
    paper.append(el("div", `${t("Voucher")}: ${doc.issuedVoucherCode}`, "pos-receipt-voucher"));
  }
  doc[decoration]?.(paper, widthMm, {
    storeName: doc.storeName, registerCode: doc.registerCode, receiptNumber: doc.receiptNumber,
    cashierName: doc.cashierName, timestamp: doc.timestamp,
  });
  return paper;
}

export interface KitchenTicketDocument {
  /** A slip that does not order new food: a second copy, or portions the kitchen must not cook. */
  readonly kind?: "copy" | "cancel";
  readonly stationName: string;
  readonly tableLabel: string;
  readonly checkName: string;
  readonly course: number;
  readonly ticketId: number;
  readonly timestamp: string;
  readonly items: readonly { readonly name: string; readonly qty: string; readonly note?: string | null }[];
}

export function renderKitchenTicketElement(doc: KitchenTicketDocument, widthMm: PaperWidthMm = 80): HTMLElement {
  const paper = el("article", undefined, `pos-receipt-paper pos-paper-${widthMm}`);
  paper.setAttribute("data-paper-width", String(widthMm));
  paper.append(
    el("div", doc.stationName.toUpperCase(), "pos-receipt-banner"),
    ...(doc.kind ? [el("div", doc.kind === "copy" ? t("DUPLICATE") : t("CANCELLED"), "pos-receipt-banner pos-receipt-duplicate")] : []),
    el("div", `${doc.tableLabel} · ${doc.checkName}`, "pos-receipt-no"),
    el("div", `${t("Course {n}", { n: doc.course })} · #${doc.ticketId} · ${doc.timestamp}`, "pos-receipt-meta"),
  );
  const items = el("div", undefined, "pos-receipt-items");
  for (const item of doc.items) {
    const row = el("div", undefined, "pos-receipt-line");
    row.append(el("strong", `${item.qty} × ${item.name}`));
    if (item.note) row.append(el("div", `${t("Kitchen note")}: ${item.note}`, "pos-receipt-line-sub"));
    items.append(row);
  }
  paper.append(items);
  return paper;
}
